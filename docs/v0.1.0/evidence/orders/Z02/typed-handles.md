# Z02 · Typed ownership across exported calls

Base `cc520426`, failing control `3a34247b`, implementation `f13becf8`.
Darwin arm64, Rust 1.100.1, LLVM/Clang 23.1.8, Node 26.15.1,
Python 3.15.3. A plain mutable Option returned zero on the VM at the
base. The handle fixture reported 15 E0310 errors before the change.

Each program instance has a synchronized registry. The key is an opaque
integer, scoped to that instance. It never encodes a pointer. IDs increase
until exhaustion. Each call checks the exact source type, including widths
which share an IR representation. A cell must be a mutable Option of an
owned transferable type. The channel transfer rules reject borrowed,
linear and thread-bound payloads. Slots are never held locked while user
code runs.

| Operation | Caller cell before and after success | Result |
| --- | --- | --- |
| Box.publish(mut cell) | Some to None | New key, zero on refusal |
| Box.lease(key, mut cell) | None to Some | True, key becomes busy |
| Box.restore(key, mut cell) | Some to None | True, busy key becomes idle |
| Box.retire(key, mut cell) | None to Some | True, idle key becomes stale |

All false or zero returns preserve both sides. Retiring gives the owned
value to the caller for ordinary destruction. Clients must restore leases
and retire unneeded slots. Keys cannot move between loaded modules.
A VM snapshot preserves idle values, outstanding leases and the ID
high-water mark via an optional, digest-covered extension. A program
without slots keeps its old snapshot encoding.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --offline --locked -p slime-cli
SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-cli/tests/typed_slots.py
wc -c target/debug/slime
cargo test --offline --locked -p slime-lower --test typed_handles -p slime-mir --test v01_op_table
cargo test --offline --locked -p slime-replay --test w04_review_adversarial --test w04_snapshot_suite --test w06_recording_privacy --test w06_review_adversarial
cargo clippy --offline --locked -p slime-lower -p slime-llvm -p slime-cranelift -p slime-live -p slime-vm -p slime-mir -p slime-replay --lib -- -D warnings
```

Both programs passed VM, JIT, native and Wasm in 1.91 seconds combined.
The debug compiler measured 167,398,656 bytes. The worker test moves
a nested buffer through a deferred restore and checks that exactly one
of two prospective borrowers obtains a lease. The other program checks
wrong-type, busy and stale keys, invalid deposits, contents and unchanged
allocation count during reuse. Three runtime and seven metadata checks
passed. The 50 existing snapshot and privacy cases passed. Strict library
Clippy passed. VM and JIT allocation refusals preserved the source value
without issuing a key. Native and Wasm have fallible publication but were
not tested under allocator fault injection.

Publication charges one allocation for a 24-byte header and the Option
payload. JIT keeps the payload storage across leases and remaps nested
collection handles through the worker transfer machinery. Host-side
temporary remapping data is outside the program allocation counter.
Cross-platform, throughput and release binary comparisons remain open.
This compiler dependency does not claim the Diff port or Z02 accepted.
