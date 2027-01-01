# Native HTTP/3 capability adapter

At f5c77d88 the [VM and JIT tests](slime-h3.md) passed, but native
calls trapped with MissingCapability. ab530395 adds the executable
probe and simultaneous listener/client control. At c7b984b5 the native
driver selects a second archive only for programs calling HTTP/3.
It includes the existing parser ABI so mixed programs have one Rust
allocator. The ordinary parser archive still builds without std.
Native callers use the same grant parser, reactor, resource limits
and error mapping as the VM and JIT. Busy operations on the same
resource return WouldBlock. A second socket can make progress during
a pending accept.

On arm64 macOS 27.3 with LLVM 23.1.8, Rust 1.100.1, Python 3.15.3
and OpenSSL 4.1.1, the first native pair completed the body but the
server timed out waiting for the peer to disconnect. A live exchange
now retains the sender. The last client handle lets QUIC drain before
the reactor exits. Native and VM, JIT and native, and two native
processes passed in 7.802 s with warm archives. Four VM and JIT
combinations passed in 2.434 s. All six provider and grant checks and
five trusted inventory cases passed. Trusted audit reported the Rust
FFI boundary and no unregistered externs. Scoped strict lint passed.

The Darwin system strip invalidated relocations in the combined
archive. LLVM strip preserved them. The local SDK layout linked and
ran the refusal probe without invoking the source build. No home path
was found in either staged archive or the probe. The ordinary archive
was 473,400 bytes, the additional archive 8,335,640 bytes, the linked
probe 3,137,560 bytes and the debug compiler 179,535,536 bytes. The
secure archive build took 27.39 s. Compare release footprints against
the last qualified toolchain. No release or publication took place.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --offline --locked -q -p slime-cli
export SLIME_BIN="$PWD/target/debug/slime"
ffi=crates/slime-net/ffi
cargo build --offline --locked --release --features secure-h3 --manifest-path "$ffi/Cargo.toml" --target-dir "$ffi/target/h3"
time python3 -B crates/slime-cli/tests/h3/native.py
time python3 -B crates/slime-cli/tests/h3/loopback.py
cargo test --offline --locked -q -p slime-net --test s05_provider_parallel --test s05_h3_provider --test s05_granted_h3
cargo test --offline --locked -q -p slime-mir --test c01_trusted_inventory
cargo clippy -q --locked --offline -p slime-net -p slime-llvm -p slime-cli -p slime-mir --no-deps -- -D warnings
cargo clippy -q --locked --offline --manifest-path "$ffi/Cargo.toml" --features secure-h3 --no-deps -- -D warnings
"$SLIME_BIN" audit --trusted crates/slime-cli/tests/h3/client.slime --json
sdk="$PWD/target/test-sdk"
mkdir -p "$sdk/bin"
cp "$SLIME_BIN" "$sdk/bin/slime"
bash tools/dist/stage-runtime.sh --features http "$sdk/share/slime"
"$sdk/bin/slime" build crates/slime-cli/tests/h3/denied.slime --target native -o target/staged-denial
target/staged-denial/denied
wc -c "$SLIME_BIN" "$sdk"/share/slime/lib/*.a target/staged-denial/denied
for file in "$sdk"/share/slime/lib/*.a target/staged-denial/denied; do
    if LC_ALL=C strings "$file" | grep -F "$HOME/" >/dev/null; then exit 1; fi
done
```

The staged layout check used the local CLI, not a release kit.
Other host SDKs, cross-targets, TCP and UDP admission together,
worker scheduling, custom deadlines, multi-certificate chains,
large protocol campaigns and independent throughput remain open.

Independent review identified a diagnostic mismatch at 83346c62.
The driver correctly required the transport archive, but reported the
ordinary HTTP archive name when the SDK lacked it. The new negative
case at 0b5de294 failed on that spelling and passed with discovery
reporting the same path it checks. No link or runtime path changed.

```sh
cargo build --offline --locked -q -p slime-cli
SLIME_BIN="$PWD/target/debug/slime" python3 -B crates/slime-cli/tests/h3/missing_archive.py
```
