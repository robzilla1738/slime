#!/usr/bin/env bash
# Use the same full, unsharded discovery as Apple Silicon CI. A small pool
# leaves room for native compiler subprocesses and sanitizer runtimes.
set -uo pipefail
rc=0
python3 -B tools/run_cargo_tests_parallel.py --jobs 3 --locked --workspace || rc=1
# Cargo's --no-run discovery does not include rustdoc cases.
cargo test --locked --workspace --doc --no-fail-fast || rc=1
exit "$rc"
