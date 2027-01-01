# Unkeyed hash operations for migration

At base `85a52097` the Rust oracle in `a74086b0` matched the published
empty digest, while Slime failed E0211 on the first `blake3` call.
`c0ce20b3` added the unkeyed digest and tree operations. The incremental
probe in `5fb98ba9` then failed E0211 on `Blake3.new`. `c1ee7cdf` keeps
the last block pending until the next byte or a final read.

On arm64 macOS 27.3.1 with Rust 1.100.1, Node 26.15.1, LLVM 23 and
a Slime CLI from `0f6b9d5d`, the following checks passed. Supply
the existing compiler path in `SLIME_BIN`, the Blood 0.0.27 executable
in `BLOOD_BIN` and the local upstream Git checkout in `BLOOD_SRC`.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export BLOOD_JOBS=2 BLOOD_NO_VERDICT_CACHE=1
time python3 -B crates/slime-port/tests/hash_vectors/test_hash.py
python3 -B crates/slime-port/tests/hash_vectors/merkle.py
git show 85a52097:std/hash.slime | wc -c
wc -c std/hash.slime
```

The first driver builds locked Rust blake3 1.8.9 offline and executes
the actual checkout's hash module with its generated assertions. VM,
JIT, native and Wasm each matched 21 independent digest and chaining
values, including partial blocks, a high chunk counter and an aligned
subtree at a nonzero offset. Parent reconstruction, 11 stream updates,
repeated digest reads and zero observed heap allocations passed.
VM rejected four invalid sizes and offsets. The warm run took 1.98 s.
The complete Wasm probe was 22,089 bytes. The module source grew
from 4,665 to 12,853 bytes.

The second driver extracted the original Merkle package at
`b3b3ac58df3326d9992321c99a4e23195970d8d3` and added one test for
14 domain-separated leaf inputs using the same independent digests.
Blood passed 28 of 28, with zero skipped or refused. Translated package
execution is a separate reader check. This is functional interoperability
coverage for the unkeyed 32-byte API. It does not qualify performance,
keyed operations, extendable output, or a release.
