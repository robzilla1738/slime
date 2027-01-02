# circular_deque

Bounded double-ended queue of signed 64-bit values backed by a caller-owned ring. Keep one queue per buffer. Push and pop from either side in constant time. Full queues reject writes without evicting data.

```slime
use circular_deque.{new_queue, push_front, push_back, pop_front, pop_back}

test "example" {
    let mut data = [0i64; 3]
    let mut q = new_queue()
    push_front(mut q, mut data, 4i64)?
    push_back(mut q, mut data, 7i64)?
    push_front(mut q, mut data, 1i64)?
    assert push_back(mut q, mut data, 9i64).is_err()
    assert pop_back(mut q, data)? == 7i64
    assert pop_front(mut q, data)? == 1i64
    assert pop_back(mut q, data)? == 4i64
    assert pop_front(mut q, data).is_err()
}
```

This library requires no grants, trusted code or external dependencies.
It supports Slime >=0.0.10 and uses MIT OR Apache-2.0 licensing.
The maintainer policy is semantic versioning. Replay the examples and
boundary checks with `slime test . --offline --no-record`.
