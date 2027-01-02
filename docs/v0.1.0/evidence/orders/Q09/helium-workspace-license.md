# Q09 · Workspace member license completeness

Fixed the single Cargo workspace member missing a `license` field: `tools/test-allocator/Cargo.toml` (`slime-test-allocator`).

- **TDD:** Added `test_all_workspace_members_declare_license` in `bench/v010/q09/tests/test_q09_rehearsal.py` (`85ebf9c7`), failing before the fix with `['tools/test-allocator/Cargo.toml']`.
- **Fix:** Added `license.workspace = true` to `tools/test-allocator/Cargo.toml` (inheriting `MIT OR Apache-2.0` from root `Cargo.toml:43`).

## Host and verification

macOS arm64 (Darwin 27.3), Rust 1.100.1, Python 3.15.3, base `63495054`.

```sh
python3 -B -m unittest discover -s bench/v010/q09/tests -p 'test_*py' -v
cargo metadata --offline --no-deps --format-version 1 | python3 -B -c 'import json,sys; pkgs=[p for p in json.load(sys.stdin)["packages"] if p["name"]=="slime-test-allocator"]; print(pkgs[0]["name"], pkgs[0]["license"])'
```

- Q09 rehearsal tests: **12/12 OK** (24.320 s).
- `cargo metadata`: `slime-test-allocator MIT OR Apache-2.0`.
- Still open: cross-OS second-machine rebuilds, `package-kit.sh --run-kit`, owner production signing key, and Q07 hold.
