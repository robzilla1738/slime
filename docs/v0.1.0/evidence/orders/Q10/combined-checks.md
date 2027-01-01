# Combined branch CI checks

On 325ac398, the unchanged runtime counter measured 46,402 full runtime C lines against the maximum of 46,397. The same failure reproduced at 0ae6ca28. Workspace Clippy rejected two bare unwraps in the clock review fixture. The independent Wasm package passed Clippy, the wasm32 check and all 15 tests. The editor check passed. Keep the existing assertions and thresholds.

```sh
python3 -B runtime/contracts/check_contracts.py
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
cargo clippy --offline --locked --manifest-path crates/slime-wasm/Cargo.toml --all-targets -- -D warnings
cargo check --offline --locked --manifest-path crates/slime-wasm/Cargo.toml --target wasm32-unknown-unknown
cargo test --offline --locked --manifest-path crates/slime-wasm/Cargo.toml
node tools/validate_editor.mjs
```
