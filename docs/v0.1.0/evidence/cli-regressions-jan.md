# CLI checks for nested differentiation and default recording

## What failed

At `68a02adc` the M02 CLI suite stopped at `nested_main_first`. It expected E_AD_UNSUPPORTED_OP for an acyclic graph. The [M02 Wave 1D change](orders/M02/README.md) supports that graph. Independent lowering and VM tests cover a diamond, three nested gradients, finite differences and both kinds of cycle.

Five other tests expected ordinary effectful releases to erase recording. The [T02 raised bar](../work/T02.md) requires default recording on recordable effects. The initial implementation was `c47b350b`. The older [0.0.10 specification](../../spec/04-capabilities-and-worlds.md) describes the previous default. Direct inspection with nm confirmed that the default network server, DB reader, HTTP server, recording fixture and task program all linked slime_record_cap and slime_runtime_record_init.

## Reproduce

macOS 27.3.1 arm64, Rust/Cargo 1.100.1, LLVM, Clang and LLD 23.1.8, Node 24.24.0. Use an isolated Cargo target directory. Run these controls on `68a02adc` and the focused checks below on each side of the correction.

```sh
export CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo test --locked --offline -p slime-lower -p slime-cli --test m02_nested_grad --test m02_review_birch_nested_grad_adversarial --test t14b_cli_record_e2e --test t02_review_aspen_default_record_adversarial --test w01_native_mcr_e2e --no-fail-fast
```

All 19 independent controls passed before the corrections. This includes the separate tests for pure binary size parity, both native recording opt-outs, default recording of effectful programs and multicore replay.

```sh
cargo test --locked --offline -q -p slime-cli --test m02_grad_syntax
cargo test --locked --offline --no-fail-fast -p slime-cli --test v007_merge3_path --test v007_server_surface --test w01_review_birch_adversarial
cargo clippy --locked --offline -p slime-cli --test v007_merge3_path --test v007_server_surface --test w01_review_birch_adversarial --test m02_grad_syntax -- -D warnings
```

## Results

- `102c7b97` tests the exact derivatives of x² at 2. Each of the original declaration orders and the forwarder must yield 4 and 2 on the VM, JIT and native backend. `f7d8ae28` adds a back edge to each negative fixture and retains the required E_AD_UNSUPPORTED_OP error. All three CLI tests passed in 3.21 s.
- `dba1dfd5` keeps the default build for the server size, application behavior and dependency checks. It adds a second build of each source with recording disabled and checks for both the recorder output key and forbidden symbols. W01 decodes a nonempty default task recording and verifies that the disabled binary ignores the output request. All 15 tests passed in 7.55 s, 4.35 s and 3.06 s across the three suites.
- Targeted Clippy passed with warnings denied in 18.65 s.
- No compiler, application or runtime source changed. The production binary delta is zero by construction. The tests add five opt-out builds and nine executions of gradient programs. Performance and other platforms remain unqualified. P03 and R09 failed separately in the original sweep and are outside this change.
