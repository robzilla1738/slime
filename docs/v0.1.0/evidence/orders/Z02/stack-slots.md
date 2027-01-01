# Z02 · Bounded recursive decoder frames

At 85eb8aa8 a two-arm recursive program passed, but 192 equivalent
arms trapped on a 71,648-byte frame. ff4f59f5 let the 192-arm case run.
3d9caefa exposed another trap with 384 arms and a 49,968-byte frame.
0928223d passes all three. No depth or memory limit changed. Verified
memory and coroutine paths keep their individual scratch slots. MIR
temporaries can share equal-size slots only in ordinary entries with
disjoint closed lifetimes. Borrowed backing, indirect field writes and
implicit failure cleanup stay separate. The original frame guard still
checks the compiled layout before entry.

On Darwin 27.3 arm64, Rust 1.100.1, LLVM 23.1.8, Python 3.15.3, the six
previously failing deep MessagePack cases on the updated translation took
6.14 seconds including 5.51 seconds compiling. The original export still
hit its 512-call guard on one case. The new export honors the inline
forwarder. Eleven frame, limit and coroutine tests and strict scoped
Clippy passed. Development CLI 167110896 bytes. Set MSGPACK to the
translated project directory from the Z02 package proof. Cross-OS
results, the qualified build and larger program costs remain open.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build -q --locked --offline -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
python3 -B crates/slime-cranelift/tests/branch_slots.py
"$SLIME_BIN" test "$MSGPACK" --backend jit --jobs 2 --offline --no-record --filter 'extension headers and timestamp' --filter 'UTF-8 offsets include' --filter 'nested container reservations' --filter 'closing deep subtrees' --filter 'stack transitions' --filter 'two hundred alternating'
cargo test -q --locked --offline -p slime-cranelift --test c03_frame_entry --test c7_review_nested_frames --test s04_jit_heap_frames --test c03_limits_parity && cargo clippy -q --offline --locked -p slime-cranelift -p slime-mir --no-deps --lib -- -D warnings
wc -c "$SLIME_BIN"
```
