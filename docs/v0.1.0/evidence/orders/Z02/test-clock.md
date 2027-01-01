# Z02 · Timed test imports

On Darwin 27.3 arm64, Rust 1.100.1 and Clang 23.1.8, the Go matcher needs to evaluate a real time bound. At 59a4e2d7 the VM refused both clock tests by default and the requested switch was unknown. The control for file access was also denied. The implementation at 0d2a7ad0 creates a separate OS clock per test only on explicit opt-in. Existing replay fixtures retain precedence. The command's default scheduling and sandbox remain unchanged. The host records capability calls for failure diagnostics.

At 4d259a3c the local test help only showed the portable case invocation. The command renderer now exposes all declared forms. Each updated usage snapshot retains every prior line and adds the missing forms. The global reference adds the option and its description. The completion list adds the option once. Neither assertions nor fixtures were removed.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo build --locked --offline -p slime-cli
cargo test --locked --offline -p slime-cli --test clock_grant --test clock_grant_help --test cli_command_goldens
cargo test --locked --offline -p slime-cli --test t11_t12_host_e2e slime_run_grants_os_clock_while_slime_test_sandboxes_it
cargo clippy --locked --offline -p slime-cli --bin slime --test clock_grant --test clock_grant_help --no-deps -- -D warnings
target/debug/slime test crates/slime-cli/tests/clock_grant/clock.slime --backend jit --jobs 2 --allow-clock --offline --no-record
wc -c target/debug/slime
```

All five CLI and help checks passed at e6db76b1, as did strict scoped Clippy. The clock checks took 0.16 seconds and help checks 3.79 seconds. The preexisting default sandbox test passed after adding the grant. The development CLI grew from 164,759,248 to 164,798,064 bytes. The original Go elapsed-time assertion and the rest of the pinned corpus still require independent qualification. Access to the clock does not make elapsed time deterministic.
