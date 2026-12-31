# test_prng

Deterministic SplitMix64 + Xoshiro256** property-testing PRNG with seed replay, unbiased bounded range sampling, and stream splitting (`@no_alloc`, zero grants, no `trusted` code).

- **License:** `MIT OR Apache-2.0`
- **Compatibility:** `slime >= 0.0.10`
- **Grants:** none
- **Maintainer policy:** semantic versioning; zero external dependencies.

```slime
let mut rng = Rng.seed(0x1234u64)
let n = rng.next_bounded(100u64)
assert n < 100u64
```
