# R18 verification in progress

The original guard accepted missing Shop data and rejected exactly 113,022 bytes on a 98,280 byte baseline due to binary rounding. The control in a8f804c5 failed 22 assertions and lacked an everyday checker. On 3b4a952b all four tests pass, including the exact boundary and its one-byte negative control.

The everyday gate validates the archived audit, R02 inventory, frozen manifest, runner, and source files before and after execution. It checks exact stdout and exit status for every previously passing ID on VM, JIT and native. A skipped repair round yields null. Programs 01 through 16 are reconstructions. Original owner-authored programs remain unavailable.

The repeated-data test failed at 6f27fae5. On 54b18b25 it passed, as did all six large-project cases including the corrupted slot and single-package edit controls. The cache ledger counts a shared slot once under its group of dependencies.

Run these from the repository root.

```sh
python3 -B tools/tests/test_r18.py
cargo test --locked -p slime-cli --bin slime repeated_object_data
cargo test --locked -p slime-cli --test large_projects
cargo build --locked --release -p slime-cli
python3 -B tools/ci_everyday.py --slime target/release/slime
python3 -B tools/ci_everyday.py --slime target/release/slime --skip-fix
```

The Linux comparison uses the pinned qualification container and ten alternating pairs against 8a355dd6. The strict workspace lint, measured comparisons and full CI are still pending. No qualification claim yet.
