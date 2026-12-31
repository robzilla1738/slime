# bloom_filter

Fixed-capacity 256-bit deterministic Bloom filter using Kirsch-Mitzenmacher double hashing (`@no_alloc`, zero grants, no `trusted` code).

- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`
- **Grants:** none
- **Maintainer policy:** semantic versioning; zero external dependencies.

```slime
let mut bf = Bloom256.new()
bf.insert(42u64)
assert bf.contains(42u64)
```
