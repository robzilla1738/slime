# Rust seed parity for wide ranges

Controls 12fdc5c6 and daf3cbf5, implementation f7d4d756. Darwin 27.3.1
arm64, Rust 1.100.1, Clang 23.1.8. The ordinary range control passed
before the change. A checked u128 range produced invalid MIR with
I64ToU64Wrap applied to a two-limb struct. Direct iteration also used
scalar comparison and increment on the struct.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
time cargo test --locked --offline -p slime-lower --test wide_ranges --test ranges
cargo clippy --locked --offline -p slime-lower --lib --test wide_ranges --no-deps -- -D warnings
wc -c crates/slime-lower/src/iter/ranges.rs
```

Five tests passed in 6.64 seconds including build. Strict targeted
Clippy passed in 14.31 seconds. The release MIR fixtures exercise
VM, JIT, native and Wasm with an independent count and endpoint values.
They include reversing the entire u128 domain, crossing signed zero,
continuing at zero, a maximum-value singleton, and a step larger than
a narrow element's entire domain. Negative and zero steps trap with
InvalidRefinement on an empty range in both VM and JIT.

The compiler uses the existing two-limb primitives and adds no runtime
dependency. For wide elements, both stride and remaining advances grow
from 8 to 16 bytes each. Narrow range storage is unchanged. The range
lowering source grew from 8,186 to 12,272 bytes. No claim about release
binary size, timing or cross-platform qualification is made here.
