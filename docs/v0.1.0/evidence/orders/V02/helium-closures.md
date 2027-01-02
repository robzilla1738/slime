# V02 — Helium closure verification on `6279f4db`

- **Branch:** `v0.1.0/fix/helium-y09-v02` (base `6279f4db`)
- **Host:** macOS `27.3.1` (`26C91`), `rustc 1.100.1 (20ddd0171 2026-11-25)`, `cargo 1.100.1 (3acc79c0c 2026-11-05)`

## AArch64 `retain_filter` `nsw`/`nuw` drift confirmed resolved

No `crates/slime-llvm/src/` code changes were needed: the prior AArch64 `retain_filter.slime` `nsw/nuw` drift (`23 -> 41`) is no longer reproducible on `6279f4db`.

```sh
export PATH="/opt/homebrew/opt/rustup/bin:/opt/homebrew/opt/llvm@23/bin:/opt/lld@23/bin:$PATH"
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked --offline -p slime-lower --test b03_llvm_slices
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo test --locked --offline -p slime-mir --test v02_b03_validation --test v02_proved_passes
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2 \
  cargo clippy --locked --offline --no-deps -p slime-db -p slime-lsp -p slime-llvm --all-targets -- -D warnings
```

- `slime-lower::b03_llvm_slices`: **2 passed; 0 failed; 0 ignored** (`0.62s`), including `llvm_slices_preserve_abi_fp_and_drop_contracts_across_opt_levels` (`retain_filter.slime`) and negative controls.
- `slime-mir::v02_b03_validation`: **3 passed; 0 failed; 0 ignored** (`0.65s`).
- `slime-mir::v02_proved_passes`: **5 passed; 0 failed; 0 ignored** (`0.08s`).
- `cargo clippy --locked --offline --no-deps -p slime-db -p slime-lsp -p slime-llvm --all-targets -- -D warnings`: **exit 0** (0 warnings).

## Still open

- A33 60-kernel performance bar and Linux/Windows cross-OS reruns remain open (see [README.md](README.md#L166-L185)).
