# Combined edition and dependency upgrade

On macOS arm64 with Cargo and rustc 1.100.1, the original restore scenario failed on `68a02adc`. The combined CRLF regression at `3cbc4f4c` failed the same way. The edition planner produced a manifest edit and the upgrade path submitted it as source, triggering the package snapshot guard. Six other replay controls passed on the base.

`3333afdc` uses the edition planner's manifest text as input to dependency pinning. It validates the final manifest once with the resolved candidate and records a single reversible edit. It refuses stale, duplicate or incomplete migration plans. The source whitelist remains unchanged.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --locked -p slime-cli --test p03_replay
cargo clippy --locked -p slime-cli --test p03_replay -- -D warnings
git diff --stat 3cbc4f4c..3333afdc
```

All eight replay tests passed in 1.73 seconds including the CRLF, comment, restore, stale-write and behavioral regression cases. Strict Clippy passed. Production code changed by +42 and −51 lines. Whole-binary size, timing and other platforms await qualification.
