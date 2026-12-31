# G09 · Recover without repeating effects

[Brief](../../../work/G09.md) · [Implementation](https://github.com/robzilla1738/slime/commit/54b5c26486e059c8af0c74763973a0a2f99132dc)

## Boundary

The first proof commit `ed7d9b98` failed with E0432 on `6788a5b2`. There was no checkpoint API for VM graph stages. The implementation at `54b5c264` admits pure map and zip stages after graph validation. It checks complete buffer versions, flat lane types, shapes, uniform and callback signatures, numeric capabilities and maximum dispatch sizes. Stateful scans, scatter, rendering and external side effects cannot be replayed as independent elements. Keep their state at a committed boundary. The caller must bind the indicated kernel, private output and exact input columns, and retain the immutable sources through publication.

1. Construct `slime_vm::compute_recovery::Checkpoint` with a validated graph, its MIR, a node, immutable buffer map, ordered devices and policy. Capture a generation for loss callbacks before launching.
2. Use `issue` for a global lane range. Submit its `columns` and `uniforms` to private storage. Use `complete` for readbacks or `failed` for backend failures. Send out-of-band loss to `device_lost` with the captured generation. The owner serializes notifications. Stale generations, repeated completions and cross-job tickets cannot advance a prefix.
3. Continue on the next admitted device. Use `finish_scalar` only if the scalar VM is selected. An exhausted route, bad payload, pinned loss or VM trap terminates the transaction. A partial host result never escapes.
4. Call `publish` for the single ownership transfer, then apply host effects once. The API does not promise durable exactly-once delivery across a crash in a separate external system.

## Focused proof

macOS 27.3.1 arm64, Apple M5 Max, Rust 1.100.1, LLVM 23.1.8. Use the project's native toolchain environment.

```sh
bash runtime/slime-rt-gpu/build.sh
env CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked --offline -p slime-lower --test g09_recovery
env CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --offline --no-deps -p slime-vm -p slime-lower --lib --test g09_recovery -- -D warnings
```

Eight tests passed in 0.05 s. Clippy passed. The development test executable was 40,346,592 bytes including compiler dependencies. No release-size comparison is claimed. Host checkpoint bytes are charged for every input and output lane plus uniforms, with checked arithmetic. The exact-budget zip passes and one byte less fails. The driver separately accounts for its dispatch and readback buffers. The retained input views do not require copying into another host snapshot.

Loss cases include pre-submission, in-flight, completed-prefix and pre-publication notifications. The controls cover zero work, suffix-only replay, cross-job and duplicate completions, numeric incompatibility, pinned failure, exhausted routes, invalid shape/type, shader rejection, impure work, one publication and a scalar trap at global lane four.

The Metal case dispatched three lanes and saved their real readback. A second asynchronous dispatch was abandoned through the host loss path, followed by driver recovery and scalar continuation at lane three. All seven lanes agreed with independent wrapping arithmetic. This exercises real hardware and forced software loss. A physical unplug or reset remains open. A01, A03, A10–A15 and A19 retain their original release requirements. The full release matrix is reserved for a major milestone.

## Independent dynamic-shape review

On the same arm64 host, reviewer commit `244feb40` reproduced two failures. An equal-count matrix passed through a one-dimensional input and a three-byte device could receive an i32 buffer. The stale completion control passed. Build `8c0afaeb` checks shape compatibility, actual per-binding extents and declared capacity before selecting a device. A two-element dispatch limit on a six-i32 binding still requires 24 bytes. Pinning at 23 bytes now fails and at 24 bytes succeeds. A 23-byte output declaration also fails before launch.

```fish
env CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo test --locked --offline -p slime-lower --test g09_review_dynamic --test g09_recovery
env CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 cargo clippy --locked --offline --no-deps -p slime-vm -p slime-lower --lib --test g09_recovery --test g09_review_dynamic -- -D warnings
```

All twelve tests passed in 0.05 s aggregate test time and focused Clippy passed. The change adds one checked extent per binding during admission and no per-lane storage. The hardware checks above remain open.
