#!/usr/bin/env bash
# The Linux CI job provides Rust, Python, Node, Clang and wasm-ld.
set -euo pipefail
python3 -B -m unittest discover -s conformance -p 'test_*.py'
cargo build --locked --release -p slime-cli --bin slime
python3 -B conformance/verify.py --slime target/release/slime --report-gates --jobs 4
