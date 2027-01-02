# P07 · Wire Linux `slime-bindgen-sandbox` into `crates/slime-interop`

- **Order:** P07 (`docs/v0.1.0/work/P07.md`)
- **Author:** `helium-s05-h3`
- **Branch:** `v0.1.0/fix/helium-p07-linux-wire` (based on `origin/v0.1.0/fix/jan-progress` @ `e8cda55a51ee2a0ede524ca33a8beeec2459ecf2`)
- **Commits:**
  - `6be57610` — proof-first test (`crates/slime-interop/tests/p07_linux_sandbox_wire.rs`)
  - `f3499d6d` — implementation (`crates/slime-interop/src/c_sandbox.rs`, `bind.rs`, `cpp_bind.rs`, and typedef-based `#include` assertion in `p07_linux_sandbox_wire.rs`)

## Environment & Tool Versions

- **macOS ARM64 host:** `rustc 1.100.1 (20ddd0171 2026-11-25)`, Homebrew `clang 23.1.8`
- **Linux x86-64 E2B sandbox (`slime-linux-x64-v2`, auto-killed):** `Linux 6.1.190+ x86_64`, Landlock ABI `2`, `rustc 1.101.0`, Ubuntu `clang 23.1.8`

## Summary of Changes (Strictly Within Owned Paths)

Zero edits outside `crates/slime-interop/` and this evidence file (zero `unsafe` code, `[lints] workspace = true` untouched, `sandbox_bindgen` default stays `cfg!(target_os = "macos")`, macOS `sandbox-exec` behavior unchanged, root checkout untouched):

1. **`crates/slime-interop/src/c_sandbox.rs`:**
   - Added `BindgenSandboxPaths::for_header(header, include_dirs, sysroot, out_dir)` collecting absolute existing paths (`header`'s parent dir — plus canonical target parent if symlinked — `include_dirs`, `sysroot` as `--ro`; `out_dir` as `--rw`; skipping `/`, empty, and missing paths).
   - Added `resolve_linux_sandbox_helper(override_val, current_exe, bundled_root)`:
     - Explicit `SLIME_BINDGEN_SANDBOX` override must be non-empty, absolute, and point to an existing executable regular file (following symlinks); invalid overrides fail closed without falling back.
     - Otherwise checks sibling `<exe_dir>/slime-bindgen-sandbox`, then companion bundle `<prefix>/bin/slime-bindgen-sandbox` from `compiler::bundled_root()`.
     - Fails closed with a clear error naming `slime-bindgen-sandbox` when absent (propagating `bundled_root()` errors).
   - Added `wrap_linux_sandbox_command(helper, cmd, paths, bundled_root)` emitting deduplicated `--ro` / `--rw` rules:
     - `--ro`: existing entries from `["/usr", "/lib", "/lib64", "/etc/ld.so.cache", "/etc/alternatives", "/proc/self"]`, `bundled_root`, absolute `cmd.get_program()` parent dir, and `paths.ro` (excluding paths already in `--rw`).
     - `--rw`: existing `paths.rw` and `/dev/null` only (never `/`, `/tmp`, header dir, or include dirs).
     - Shares `copy_cmd_context` with macOS `sandbox-exec` to preserve `current_dir`, `env`, and `env_remove`.
   - Keeps other platforms fail-closed with a clear error naming macOS `sandbox-exec` and Linux `slime-bindgen-sandbox`.
   - Added unit tests covering helper discovery, invalid override rejection, sibling/bundle lookup, strict `--ro`/`--rw` construction, deduplication, and command context preservation.
2. **`crates/slime-interop/src/bind.rs` & `crates/slime-interop/src/cpp_bind.rs`:**
   - Passed `BindgenSandboxPaths` from `run_clang_ast_json`, `run_clang_macros` (with `sysroot` and `out_dir`), and `bind_cpp_header` (with `include_dirs`, no `out_dir`).
   - Updated `sandbox_bindgen` doc comments to document Linux `slime-bindgen-sandbox`.
3. **`crates/slime-interop/tests/p07_linux_sandbox_wire.rs`:**
   - Control on macOS confirms `sandbox-exec` confines `bind_header` (with sibling `local.h` + `-I ext.h` typedefs) and C++20 `bind_cpp_header`.
   - On Linux, verifies missing helper fail-closed, 4 invalid `SLIME_BINDGEN_SANDBOX` overrides fail-closed, live `tools/toolchain/slime_bindgen_sandbox.c` compilation (`-std=c11 -O2 -Wall -Wextra -Werror`), confined `bind_header` and C++20 `bind_cpp_header`, exact `--ro`/`--rw` argv audit, out-of-scope `#include` rejection under Landlock, and a replayed exact-policy probe blocking out-of-scope read/write/truncate, `--ro` write/truncate, and TCP `bind`/`connect` while allowing writes inside `out_dir`.

## Verification Commands & Results

### macOS ARM64

```sh
cargo test --locked --offline -p slime-interop --lib
cargo test --locked --offline -p slime-interop --test p07_linux_sandbox_wire --test p07_helium_closures --test p07_review_helium_adversarial
cargo clippy --locked --offline --no-deps -p slime-interop --all-targets -- -D warnings
```

- `slime-interop --lib` (`c_sandbox::tests`): **2 passed, 0 failed** (`0.16s`).
- `p07_linux_sandbox_wire`: **1 passed, 0 failed** (`2.10s`).
- `p07_helium_closures`: **6 passed, 0 failed** (`23.54s`).
- `p07_review_helium_adversarial`: **6 passed, 0 failed** (`3.32s`).
- `cargo clippy --locked --offline --no-deps -p slime-interop --all-targets -- -D warnings`: **exit 0** (`10.48s`, 0 warnings).

### Linux x86-64 E2B (`slime-linux-x64-v2`, auto-killed)

Built from a 4-member temp workspace (`slime-diagnostics`, `slime-syntax`, `slime-mir`, `slime-interop`) with matching `[workspace.package]` and `[workspace.lints]`, `contracts/`, `tools/toolchain/`, and `runtime/{slime-rt-abi,slime-rt-c,slime-rt-web}/`:

```sh
# Red control with e8cda55a c_sandbox.rs / bind.rs / cpp_bind.rs:
cargo test --offline -p slime-interop --test p07_linux_sandbox_wire -- --nocapture
# Restored HEAD:
cargo test --offline -p slime-interop --lib c_sandbox -- --nocapture
cargo test --offline -p slime-interop --test p07_linux_sandbox_wire -- --nocapture
cargo test --offline -p slime-interop --test p07_helium_closures -- --nocapture
cargo test --offline -p slime-interop --test p07_review_helium_adversarial -- --nocapture
cargo clippy --offline --no-deps -p slime-interop --all-targets -- -D warnings
```

- **RED baseline (`e8cda55a`):** `RED_RC=101` — `unexpected missing-helper error: failed to run clang: OS bindgen sandbox confinement requires macOS sandbox-exec (Linux C runtime confinement lives in slime_sandbox.c Landlock/seccomp)`.
- **GREEN (`f3499d6d`):**
  - `slime-interop --lib c_sandbox`: **2 passed, 0 failed** (`0.00s`).
  - `p07_linux_sandbox_wire`: **1 passed, 0 failed** (`6.27s`, `LINUX_BINDGEN_POLICY_DENY_OK` on kernel `6.1.190+` Landlock ABI `2`, confirming `truncate` blocked alongside read/write/network escapes).
  - `p07_helium_closures`: **6 passed, 0 failed** (`4.95s`).
  - `p07_review_helium_adversarial`: **6 passed, 0 failed** (`4.76s`).
  - `cargo clippy --offline --no-deps -p slime-interop --all-targets -- -D warnings`: **exit 0** (`8.84s`, 0 warnings).

## Open Items & Honest Disclosures

- **Default on Linux:** `BindOptions::sandbox_bindgen` and `CppBindOptions::sandbox_bindgen` remain `cfg!(target_os = "macos")` by default so existing tests and unbundled host dev environments keep working unchanged; callers opt into Linux confinement via `sandbox_bindgen = true` with `SLIME_BINDGEN_SANDBOX` or an installed companion prefix (`bin/slime-bindgen-sandbox`).
- **Full-workspace / cross-OS checks:** Live Linux ARM64, Windows sandbox backend, `tools/dist/package_toolchain.sh` bundling of the Linux companion archive, and full `cargo test -p slime-interop` (including targets requiring a prebuilt `target/release/slime` binary) remain open.
