# Q09 Evidence · E2B Linux x86-64 Compact SDK Kit & W8 Pin Closure (`helium-dist-e2b`)

- **Branch:** `v0.1.0/fix/helium-dist-e2b` (base `ff3f0ad0`, tested on clean `git archive` snapshot of `21e6254e`)
- **Environment:** E2B Linux x86-64 (`slime-linux-x64-v2`, `Linux 6.1.190+ x86_64`, `NPROC=4`, `Python 3.12.3`, `rustc 1.101.0`, `cargo 1.101.0`, `Node v22.24.0`, `Debian dpkg-deb 1.22.6`, no `zstd` CLI)
- **macOS host:** `Darwin arm64`, `Python 3.15.3`, `Node v26.15.1`
- **No nerfs:** `10,000,000` decimal-byte compact SDK limit in `tools/dist/pack_archive.py` and `bench/v06/w8/check-kit.py` is unchanged; no features or libraries were dropped; `SLIME_PERF_OVERRIDE` was not used; no publication or tag was created.

## Root Cause Fixed (`634aba29`)

On base `ff3f0ad0`, `bash tools/dist/package-kit.sh` failed on Linux x86-64 at line 96 (`node tools/dist/package-lens.mjs "$root" "$epoch"` -> `bench/v03/w8/archive.mjs::verifyPin()`):

- Commit `157f2023` (Q06 metadata) added `license = "MIT OR Apache-2.0"` and `slime = ">=0.0.10"` to `packages/lens_core/slime.toml` and updated `packages/lens_core/slime.lock` without refreshing `bench/v03/w8/public-pin.json`.
- With coordinator approval (`#86`), commit `634aba29` updated only those two SHA-256 entries in `bench/v03/w8/public-pin.json` (matching prior precedent `a61f3371` / `6346d06`):
  - `packages/lens_core/slime.toml`: `663f77f9d11c28cd1c514fd0930689eb9cfb493f0a1b8beeabb1ce9c828f432b` -> `5e3f0ccb810574ef8cd315145cc4bd4ecd7b2e2e9d3b39ac383697f7ca7eec5f`
  - `packages/lens_core/slime.lock`: `00396aee5017cb6c23039c1d062dc1b9c7d4df9f83cb398b15f2f664889de496` -> `9d1e46aa5fbb96ed4662f2886bc50fbf0f11ee9c38f2a428d0e816d813cd141b`
- Resulting `verifyPin()` digest: `792465b717cb3b06fc3b483267504f426b0894ef757d41b6118fca908aa9603f`.

## Commands

```sh
# W8 pin check (macOS and E2B Linux)
node -e 'import("./bench/v03/w8/archive.mjs").then(m => console.log("PIN_OK", m.verifyPin()))'

# Q09 unit tests on E2B Linux after warming Cargo cache for --offline
cargo fetch --locked --quiet
cargo fetch --locked --quiet --manifest-path crates/slime-net/ffi/Cargo.toml
python3 -B -m unittest -v \
  bench/v010/q09/tests/test_q09_rehearsal.py \
  bench/v010/q09/tests/test_review_spruce_q09_adversarial.py

# Clean-HEAD Linux x86-64 compact SDK build (E2B slime-linux-x64-v2, --jobs 4)
export CARGO_TARGET_DIR=/tmp/slime-kit-target
bash tools/dist/package-kit.sh 2>&1 | tee /tmp/package-kit.log

# Separate runtime size breakdown (E2B slime-linux-x64-v2)
export SLIME_STANDALONE_TARGET_DIR=/tmp/rt_target
bash tools/dist/stage-runtime.sh /tmp/rt_stage
```

## Before and After

- **Before (`ff3f0ad0` / `382aac47`, E2B Linux `task-242`):**
  - `cargo fetch` required in `slime-linux-x64-v2` before `--offline` builds (`flate2` absent in base sandbox cache).
  - `package-kit.sh` exited `1` at `package-lens.mjs`: `AssertionError [ERR_ASSERTION]: W8 public fixture changed` (`packages/lens_core/slime.{toml,lock}`).
  - `slime-0.0.10-4a69c6f9da70-linux-x86_64.tar.gz` symbols companion built in `7m 20s`: `24,510,123` bytes (`sha256=b2d34581449452a2e00ebe6e007d86d07c8b01e9e0fec20ba37ede8ee6a918f9`).
- **After (`21e6254e`, E2B Linux `task-395`, auto-killed `icpr293mp6ujsjgi06bcx`):**
  - `PIN_OK 792465b717cb3b06fc3b483267504f426b0894ef757d41b6118fca908aa9603f`.
  - Q09 unit tests: **11/11 OK** (`1.064s`).
  - `package-kit.sh` cleared compiler build (`7m 00s`, fat LTO, `codegen-units=1`), `stage-compiler.sh` (`symbols` `.tar.gz`: `24,510,122` bytes, `sha256=d5912a81de41de22ee0b3569999887690ca021479404cce16d28a562f5f39316`), `notices.mjs` (`148` third-party packages), `libslime_net_h3_ffi.a` (`41.90s`), `stream_parser` lock generation, `package-lens.mjs` (**PASS**), and `pack_archive.py` XZ round-trip verification.
  - `pack_archive.py` **rightfully exited `1`** on the hard 10 MB decimal budget:
    ```text
    Built /tmp/slime-kit.ll9ymL/slime-0.0.10-2e41d14ea50b-linux-x86_64.tar.xz (12849908 bytes, sha256=989cfbeb5a0f9069767605379d0beee4fd6c7e55648124a12fd0f79fd90d5d63)
    ERROR: offline kit exceeds 10 MB decimal budget: 12849908 bytes
    ```

## Measured Size Breakdown (vs `9,957,790` B in v0.0.6)

| Component | Uncompressed (B) | `xz -9` (`FILTER_X86` + `LZMA2`) (B) | Source |
| --- | ---: | ---: | --- |
| **Total Linux x86-64 SDK kit** | — | **`12,849,908`** | E2B `task-395` (`+2,849,908` B over `10,000,000` B limit) |
| `stage-runtime.sh` total | `18,237,440` | `2,861,104` | E2B `task-412` (dictionary shared across libs) |
| — `libslime_net_h3_ffi.a` | `12,390,400` | `2,114,104` | E2B `task-412` (`aws-lc-sys` + `rustls` + `quinn` + `h3` + `tokio`, not in v0.0.6 kit) |
| — `libslime_net_ffi.a` | `2,611,200` | `349,380` | E2B `task-412` |
| — `runtime/` C sources | `2,723,840` | `625,276` | E2B `task-412` (`desktop` `344,308`, `clap` `69,892`, `io+net+http` `46,480`, `native+c` `43,736`, `gpu` `108`) |
| `std` + `examples` + 3 bundled packages | `1,945,600` | `328,100` | local `lzma` preset 9 (no `FILTER_X86`) |
| `runtime/slime-rt-web` | `419,840` | `88,900` | local `lzma` preset 9 (no `FILTER_X86`) |
| Copied docs + `LICENSE` | `61,440` | `19,304` | local `lzma` preset 9 (no `FILTER_X86`) |
| Remainder (`bin/slime`, `lens-embed.tar.gz`, `NOTICES.txt`, `tools/`) | — | `~9,552,500` | derived from total minus above |

Note: `TOTAL_STAGE_RUNTIME` (`2,861,104` B) is smaller than the sum of individual component archives because `xz -9` shares dictionary matches across files. Even omitting `libslime_net_h3_ffi.a` would leave `~10.74 MB`, still above `10,000,000` B because the `0.0.10` compiler itself grew since `0.0.6`.

## Still Open (Honest Disclosure)

- **Compact Linux x86-64 SDK kit budget miss (`12,849,908` B >= `10,000,000` B):** blocks `package-kit.sh` exit `0`, `bench/v06/w8/check-kit.py`, `slime-smoke`, `verify-dispatch.sh`, and the two-install Linux offline kit reproducibility check until the owner decides whether to trim compiler/H3 archive size (e.g., optional H3 companion download or crate/feature size reductions) or revise the compact kit budget.
- **Pre-existing `bench/v06/w8/verify.mjs` drift:** already fails on `ff3f0ad0` because `a61f3371` updated `bench/v03/w8/public-pin.json` without updating the historical `verify.mjs` pin digest (`d005998a...`).
- **Pre-existing `readelf` notice:** `stage-compiler.sh` prints `readelf: Error: Unable to find program interpreter name` during symbol separation (non-fatal; `.debug_line` check and symbol archive creation succeed).
- **Not run in this order:** macOS ARM64 `package-kit.sh` rebuild, full `rehearse_release.py --run-kit`, two-checkout Linux compiler rebuild reproducibility, and physical Windows/cross-OS release checks.
