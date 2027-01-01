# Z02 · Cranelift allocation bytes

Proof `3df34ca5`, host and tiered integration `f07789ae`, shared layout adoption
`989d2dd5` on MIR `c740237d`. macOS 27.3.1 arm64, Rust 1.100.0.

The counter records the entire logical payload of each successful allocation
in the current execution context. A larger slab counts at its full new size.
Reuse, failed requests, releases and worker-local allocations add no bytes
to the caller's counter. Live memory limits still charge growth deltas and
the JIT can use wider carriers internally. Conversion from columns to a
stable table moves the field storage and requests slot metadata only.

## Reproduce

Run in a separate worktree with its own build directory.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export DYLD_FALLBACK_LIBRARY_PATH="$(rustc --print sysroot)/lib"
cargo build --offline --locked -p slime-cranelift
cargo test --offline --locked -p slime-cranelift --test z02_heap_bytes
cargo test --offline --locked -p slime-cranelift --test z02_heap_bytes --test t12b_concurrency_jit --test collection_trace --test t10_t13b_jit --test c03_limits_parity
cargo test --offline --locked -p slime-cranelift --lib net_park_tests
cargo clippy --offline --locked -p slime-cranelift --test z02_heap_bytes --no-deps -- -D warnings
find "${CARGO_TARGET_DIR:-target}" -name 'libslime_cranelift*.rlib' -exec stat -f %z {} \;
```

## Results

The control build at `ab848b90` passed. The new intrinsic at `26c3b422`
initially failed exhaustive lowering (E0004). After adding the mapping,
the count control passed and the byte test still returned 0 instead of 98.
The tiered proof also first returned 0 instead of 196 because the graph
checker excluded all intrinsics. Only the two synchronized allocation
observers now qualify for transfer.

All five focused checks passed. The warm session observed 98 then 196 bytes
and 5 then 10 events. The independent arithmetic uses three packed byte
capacities (2, 4 and 32), two 24-byte stable rows and three 4-byte column
values. Thirteen packed halfwords and three heap cells yielded 50 bytes.
Failures at each of five allocation points left 0, 2, 50, 62 and 66 bytes.
Each fresh tiered execution ran one VM caller and two JIT callees with a
total of 196 bytes.

Twelve existing integration cases and six channel, wait and lock unit cases
also passed. Strict scoped Clippy passed. The integration run before adding
the halfword case took 9.78 s including compilation. The final five-case
test run took 1.70 s, the wait suite 3.38 s and Clippy 8.21 s. Local debug
rlib sizes were 14,583,560 and 14,591,336 bytes before and after, including
shared MIR changes. These are build artifacts only. Cross-engine Slime
programs, release size and guarded performance remain separate checks.
