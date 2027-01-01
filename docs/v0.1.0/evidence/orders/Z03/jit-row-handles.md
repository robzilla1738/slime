# JIT nested row ownership

Proofs 9ee6240d, 75ed0061, e9910cd1, cd176601. Changes d64dd400 and
fef405d6. Darwin 27.3.1 arm64, Rust 1.100.1, Clang 23.1.8.

The original scalar control passed. After stable and swap removal,
clear and final drop, only 9 of 11 backing allocations were released.
Both a rejected try_insert and replacement of an owned row released
2 of 3. JIT table columns stored detached VM collections while the
registry still held the originals. Reading a row then registered more
copies. Program-owned rows now retain their original backing IDs.
The ABI materializes owned values only at the external boundary.
A destructive removal retires its children, a take moves them, and
direct reads borrow. Parallel transfer follows and remaps live children.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --locked --offline -p slime-cranelift --lib row_handles
cargo test --locked --offline -p slime-lower --test jit_row_lifetime
cargo clippy --locked --offline -p slime-cranelift --lib --tests --no-deps -- -D warnings
cargo test --locked --offline -p slime-cranelift --lib par_handles
cargo test --locked --offline -p slime-cranelift --lib release_
wc -c crates/slime-cranelift/src/iter/table.rs
```

The first three commands passed in 11.34 seconds including build.
All five program controls balance frees and allocations. The registry
test covers repeated reads by ID and dense index without ID growth,
destructive removal, a transferred child surviving parent release,
and an external round trip with no live handles left. Two parallel
transfer and three release controls also passed. The table runtime
source fell from 60,673 to 52,169 bytes. This is not a performance
or binary size qualification.

Integration requires the separate owning-snapshot lowering. A local
combined check at d64dd400 with a7b08f2a used the reviewer's original
compaction case and a harness for row_snapshot.slime.

```sh
cargo test --locked --offline -p slime-lower --test review_transfer_compaction --test review_snapshot_tmp --no-fail-fast -- --nocapture
```

That local combination returned the expected independent values and
balanced 26/26 releases in VM and JIT for compaction and 5/5 in JIT for
snapshot mutation. The temporary harness is local only. The reviewer's
case stays separate. Invalid-ID set input disposal happens before the
runtime call and still requires a separate lowering check.
