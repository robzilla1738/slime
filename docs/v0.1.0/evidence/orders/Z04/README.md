# Z04 Evidence — Prove the Compiler Built Itself Honestly

- **Order:** `Z04` (`docs/v0.1.0/work/Z04.md`), scorecard rows `A01`, `A26`, `A41`
- **Branch:** `v0.1.0/work/Z04-prove-the-compiler-built-itself-honestly`
- **Assigned base:** `v0.1.0/integration` (`fd0e36d4f9e2bbd13a3142cd0eb1a85f9e4eb623`)
- **Agent / Ledger identity:** `helium-z03`
- **Status:** Verified **3-stage self-hosting fixed point** (`stage2 == stage3 == stage4`), **diverse Rust seed DDC** (`--release`, `--dev`, and `--target c --release` producing three distinct Stage-1 seeds and bit-identical Stage-2/3 outputs `9d45f319...` / `552011f6...`), **diverse host C compiler DDC** (`Homebrew clang 23.1.8` vs `Apple clang 21.0.0` with bidirectional cross-compiler checks), **environment/path perturbation reproducibility**, and a **real self-reproducing Thompson trusting-trust negative control** where naive `stage2 == stage3` is fooled and DDC catches it. **Cross-OS (Linux/Windows) and third-party independent host rebuilds remain honestly open** (see *Gaps and Open Items*).

## Machine and Tool Versions

- **Host:** Apple M5 Max (`arm64`), 18 cores, 128 GiB RAM
- **OS:** macOS `27.3.1` (`Darwin 27.3.0`, build `26C91`)
- **Host compilers & tools:**
  - `Homebrew clang version 23.1.8` (primary C compiler `cc0`)
  - `Apple clang version 21.0.0 (clang-2100.5.3.3)` (diverse C compiler `cc1`)
  - `Python 3.15.3` (stdlib only — zero external packages)
  - Rust seed `slime` SHA-256: `6223fa7d29056c0cf61699ac79abd12385c35702c961b36f6a30a0a29c8ab061`

## What Was Built (`tools/bootstrap/`)

| File | Role |
| --- | --- |
| `tools/bootstrap/ddc_verify.py` | Short, readable, stdlib-only verifier implementing `verify` (4-stage fixed point, diverse Rust `--release`/`--dev` seed, diverse host C compiler bidirectional cross-compile DDC, env/path perturbation reproducibility, canonical JSON receipt) and `trojan-test` (real self-reproducing Thompson C11 byte-array quine control) |
| `tools/bootstrap/tests/test_z04_ddc.py` | Focused `unittest` suite covering clean DDC + env reproducibility, planted Thompson trojan (fooled `s2 == s3`, caught by DDC), missing compiler fail-closed, and absolute `--work` fail-closed |
| `tools/bootstrap/README.md` | Added concise Z04 starting-point section pointing to `ddc_verify.py` and evidence |

## Exact Verification Commands

```sh
python3 tools/bootstrap/ddc_verify.py verify --slime "$SLIME" --receipt .z04_receipt.json
python3 tools/bootstrap/ddc_verify.py trojan-test --slime "$SLIME"
SLIME="$SLIME" python3 -m unittest tools/bootstrap/tests/test_z04_ddc.py -v
```

## Measured Results

### 1. Clean DDC & Reproducibility (`ddc_verify.py verify` — `13/13` checks `true`, `verdict: PASS`)

| Stage / Path | Compiler / Profile | Time (s) | Bytes | C11 SHA-256 | Binary SHA-256 |
| --- | --- | ---: | ---: | --- | --- |
| `primary_s1_release` | Rust seed `--release` | `2.543` | `1,095,768` | — | `933981bad3d59141c0da4f0c46c71c505d1b30d609611f81f5b753d8cdfc3bb7` |
| `primary_s2` | `s1_rel` + Clang 23.1.8 | `2.315` | `356,552` | `9d45f31925b5f90870dc61bee33e082a3c922c04cf2750724c9b56792befd4be` | `552011f643c61e53ef3460d9c4bfde844335dad14116a3ee7909bbfbbaae6fff` |
| `primary_s3` | `s2` + Clang 23.1.8 | `2.311` | `356,552` | `9d45f31925b5f90870dc61bee33e082a3c922c04cf2750724c9b56792befd4be` | `552011f643c61e53ef3460d9c4bfde844335dad14116a3ee7909bbfbbaae6fff` |
| `primary_s4` | `s3` + Clang 23.1.8 | `2.455` | `356,552` | `9d45f31925b5f90870dc61bee33e082a3c922c04cf2750724c9b56792befd4be` | `552011f643c61e53ef3460d9c4bfde844335dad14116a3ee7909bbfbbaae6fff` |
| `diverse_s1_dev` | Rust seed `--dev` | `2.536` | `5,292,712` | — | `71c342d3a833a07241f443686686bb21bd908dd915a93e6ad8c8e9b612dbebc3` |
| `diverse_r2` | `s1_dev` + Clang 23.1.8 | `3.219` | `356,552` | `9d45f31925b5f90870dc61bee33e082a3c922c04cf2750724c9b56792befd4be` | `552011f643c61e53ef3460d9c4bfde844335dad14116a3ee7909bbfbbaae6fff` |
| `diverse_r3` | `r2` + Clang 23.1.8 | `2.468` | `356,552` | `9d45f31925b5f90870dc61bee33e082a3c922c04cf2750724c9b56792befd4be` | `552011f643c61e53ef3460d9c4bfde844335dad14116a3ee7909bbfbbaae6fff` |
| `alt_s2` | `s1_dev` + Apple Clang 21.0.0 | `3.679` | — | `9d45f31925b5f90870dc61bee33e082a3c922c04cf2750724c9b56792befd4be` | `9f8d8ab125e64c31b71da29c553266022d3dbacd53dd5be4396c0ef09e8726e2` |
| `alt_s3` | `alt_s2` + Apple Clang 21.0.0 | `3.397` | — | `9d45f31925b5f90870dc61bee33e082a3c922c04cf2750724c9b56792befd4be` | `9f8d8ab125e64c31b71da29c553266022d3dbacd53dd5be4396c0ef09e8726e2` |
| `cross_alt_to_primary` | `alt_s2` emits C → Clang 23.1.8 | — | `356,552` | `9d45f31925b5f90870dc61bee33e082a3c922c04cf2750724c9b56792befd4be` | `552011f643c61e53ef3460d9c4bfde844335dad14116a3ee7909bbfbbaae6fff` |
| `cross_primary_to_alt` | `s2` emits C → Apple Clang 21.0.0 | — | — | `9d45f31925b5f90870dc61bee33e082a3c922c04cf2750724c9b56792befd4be` | `9f8d8ab125e64c31b71da29c553266022d3dbacd53dd5be4396c0ef09e8726e2` |
| `env_alpha` | `SOURCE_DATE_EPOCH=0 TZ=UTC USER=builder-a` | — | `356,552` | `9d45f31925b5f90870dc61bee33e082a3c922c04cf2750724c9b56792befd4be` | `552011f643c61e53ef3460d9c4bfde844335dad14116a3ee7909bbfbbaae6fff` |
| `env_beta` | `SOURCE_DATE_EPOCH=1700000000 TZ=America/Chicago USER=builder-b` (different path) | — | `356,552` | `9d45f31925b5f90870dc61bee33e082a3c922c04cf2750724c9b56792befd4be` | `552011f643c61e53ef3460d9c4bfde844335dad14116a3ee7909bbfbbaae6fff` |

- `primary_s2.c` size: `905,562 B` (all 13 C11 emissions across every path share SHA-256 `9d45f319...`).
- Self-check on `s2`, `s3`, and `r2`: `{"modules":11,"diags":[]}` (`rc=0`); arithmetic probe `println(6 * 7)` outputs `42` on all three.
- Input `compiler/` manifest hashed `15` files (recorded in `ddc_verify.py` JSON receipt).

### 2. Planted Self-Reproducing Thompson Trojan Negative Control (`ddc_verify.py trojan-test`)

- **Clean `s2` C11 SHA-256:** `9d45f31925b5f90870dc61bee33e082a3c922c04cf2750724c9b56792befd4be`
- **Clean `s2` binary SHA-256:** `552011f643c61e53ef3460d9c4bfde844335dad14116a3ee7909bbfbbaae6fff`
- **Trojan `s2` C11 SHA-256:** `20f081f36a0aea3911babbd8ffd63b97792c1354170ade3e28bb6f02a8f00c47`
- **Trojan `s3` C11 SHA-256:** `20f081f36a0aea3911babbd8ffd63b97792c1354170ade3e28bb6f02a8f00c47` *(identical — naive `s2 == s3` fooled!)*
- **Trojan `s2` binary SHA-256:** `a054809eba92c00a6088a9ef8602de5dcc4e3519207c9932f7ac672808837cb6`
- **Trojan `s3` binary SHA-256:** `a054809eba92c00a6088a9ef8602de5dcc4e3519207c9932f7ac672808837cb6` *(identical — naive A41 fooled!)*
- `user_output_infected: true` (compiling benign `user.slime` with `trojan_s2` injects `Z04_THOMPSON_BACKDOOR` into `user.c`)
- `naive_self_host_fooled: true`
- `ddc_caught_trojan: true` (`trojan_s2 != clean_s2` on both C11 and binary)
- `verdict: PASS`

### 3. Unit Tests (`tools/bootstrap/tests/test_z04_ddc.py`)

- `TestZ04Ddc` (`SLIME` required): `test_absolute_work_dir_rejected`, `test_clean_ddc_and_env_reproducibility`, `test_missing_compiler_fails_closed`, `test_planted_thompson_trojan_fools_naive_but_caught_by_ddc` ... all `ok`.
- `TestZ04DdcValidation` (runs without `SLIME`): `test_work_traversal_dot_and_symlink_rejected_for_both_subcommands` (`""`, `"."`, `".."`, `"../__z04_escape_probe__"`, `"sub/../../__z04_escape_probe__"`, symlink, `"/tmp/z04_abs"` all exit `2` cleanly), `test_missing_or_duplicate_cc_rejected_for_both_subcommands` (missing, existing+missing, duplicate `--cc` all exit `2` cleanly) ... all `ok`.
- Round 2 total: `6/6 OK` in `69.960 s` (Round 1 was `4/4 OK` in `45.219 s`).

### 4. Round 2 Review Fixes

- Shared `resolve_work_dir` and `resolve_inputs` helpers in `tools/bootstrap/ddc_verify.py` so both `verify` and `trojan-test` reject empty/absolute/symlink/`..`/`.` `--work` paths and missing or duplicate `--cc` flags with exit code `2` before any `rmtree` or build step.

### 5. Addendum — Independent `--target c` Seed Path (`E0611` Root-Cause Fix)

- **Root cause:** `crates/slime-cli/src/commands/build/mod.rs` unconditionally passed `AbiExports::PublicFallback` for `BuildTarget::C`, causing internal `pub fn` helpers (returning `String`/`Vec`) in binary-only `[[bin]]` packages such as `compiler/slime.toml` to fail with `E0611`.
- **Fix:** Only binary-only `[[bin]]` packages (`!m.bins.is_empty() && m.lib.is_none()`) built with `--target c` without `--lib` use `AbiExports::ExplicitOnly`. Explicit `@export` boundaries, `--lib` builds, and `[lib]` packages keep strict `E0611` enforcement (verified by `ticket17_multifile_abi` **5/5**).
- **Verified independent `--target c` seed (`slime build compiler/src/main.slime --target c --release`):**
  - `libmain.o`: `1,936,416 B` (`sha256: d5619596a2d5e3cd8c0405659d16639daad26491accc70c9856fd932b6626471`)
  - `libmain.a`: `1,938,920 B` (`sha256: ed9aa86b498908a3f205d0ba0403d5dfadb7fc2b1d57911f21ef7e1b6710c2c1`)
  - Linked with `slime_rt.c` + `slime_io.c` + `slime_io_v1.c` + `slime_cap_fs.c` + `slime_cap_process.c` + `slime_lifecycle.c` + `slime_child_scope.c` (`-DSLIME_HAS_CHILD_SCOPE`) and a 4-line `slime_cap_process_init(argc, argv)` driver (`llvm-objcopy --redefine-sym _main=_slime_c_seed_main`) -> `slimec_c_seed` (`sha256: bc9c38cd6e8c82b4f8101ecb52d4a1d087a70ea144dbc74179a499cb0be491f1`).
  - `slimec_c_seed check compiler/src/main.slime` -> `{"modules":11,"diags":[]}` (`rc=0`).
  - `cs2/slimec.c` == `cs3/slimec.c`: **`9d45f31925b5f90870dc61bee33e082a3c922c04cf2750724c9b56792befd4be`** (exact match to all 13 `ddc_verify.py` emissions).
  - `cs2/slimec` == `cs3/slimec`: **`552011f643c61e53ef3460d9c4bfde844335dad14116a3ee7909bbfbbaae6fff`** (exact match to `primary_s2`, `primary_s3`, `primary_s4`, `diverse_r2`, `diverse_r3`, `cross_alt_to_primary`, `env_alpha`, and `env_beta`).

## Gaps and Open Items (Honest Accounting — No Nerfs)

1. **Three-system cross-OS bootstrap (`Z04.md`):** Verified on **macOS arm64 (`Darwin 27.3.0`)** only. Linux (`x86_64` / `arm64`) and Windows (`x86_64`) independent bootstrap runs and receipts remain open.
2. **Independent third-party host rebuild & GCC comparison:** Only Clang-family C compilers (`23.1.8` and `21.0.0`) were installed on this host; GCC/third-party-host rebuilds remain open.
3. **Full Rust compiler retirement (`A41` / `A01` / `A26`):** Depends on closing the `Z03` scope gaps (full 285k-line Rust parity, non-C backends, LSP, incremental DB, full corpus/package check parity).
