# Wave 3 Provisional-Order Closures — `helium3-prov-v3`

- **Branch:** `v0.1.0/fix/helium3-prov-v3`
- **Base commit:** `1ced669432d7dfb9302d383e0f5e05231e0e9a03`
- **Author:** `prov-v3-cli-lsp`
- **Host machine:** macOS `27.3.0` (`arm64`, Darwin; shared swarm host, loadavg `65–87` during runs)
- **Tools (local):** `rustc 1.100.1 (20ddd0171 2026-11-25)`, `Homebrew clang version 23.1.8`, `Node v26.15.1`, `Python 3.15.3`
- **Tools (E2B Linux x86-64 `slime-linux-x64-v2`):** Linux `6.1.190+ x86_64`, `rustc 1.101.0 (4fe83d837 2026-12-22)`, `Ubuntu clang version 23.1.8`, `Node v22.24.0`, `Python 3.12.3`
- **File ownership:** strictly `crates/slime-cli/`, `crates/slime-lsp/`, `crates/slime-db/`, `tools/freestanding/build.py`, `tools/dist/`, and `docs/v0.1.0/evidence/orders/Q10/helium3-prov-v3.md`. No changes to `Cargo.lock`, `bench/v03/w8/public-pin.json`, `runtime/`, `compiler/`, `packages/`, or any crate outside `slime-{cli,lsp,db}`.
- **No nerfs:** zero lowered caps, zero weakened tests, zero silent fallbacks, no perf-guard override.

## Deliverables & Before/After Results

### 1. `Q08` — `--scale-95k` dev-watch reload (`709.66 ms` -> `4.875 ms`)
- **Files:** `crates/slime-cli/src/commands/dev/mod.rs`, `crates/slime-cli/src/dev_host.rs`
- **Baseline (`1ced6694` release binary):**
  - `python3 bench/v010/q08/verify_dev_watch.py --slime <base-slime> --scale-95k` -> `Q08_DEV_WATCH_OVER_BUDGET` (`RC=1`), `lines=95001`, `init_ms=7042.961`, `reload_ms=[709.66, 709.058]`, `worst_reload_ms=709.66`, `max_reload_ms=50.0`.
- **Root cause found by phase profiling:**
  - After wiring `db.set_file_for_watch`, `single_fn_body_candidate` -> `session.hot_swap_function`, and `dev_host.apply_body_only_reload` (reusing the cached state schema when no structs/enums/shaders changed), phase profiling showed:
    - `db=0.54–1.21 ms`, `snap1=2.06–2.25 ms`, `diag=0.00 ms`, `stage=1.28–1.58 ms`, `call=0.01 ms`
    - `read=561.13–657.75 ms` (**99.1%** of reload time!)
  - Direct macOS microbenchmark isolated the stall to `open()` on freshly overwritten 2.17 MB files (`open=531.214 ms`, `read=0.376 ms`), whereas positional `pread()` on an already-open fd took `0.312 ms` (`1,700×` faster). `commands/dev/mod.rs` bypassed `Inputs`'s resident `SourceHandle` by calling `read_watched_text(file)` on every save.
- **Fix:** Switched the watch reload loop in `crates/slime-cli/src/commands/dev/mod.rs` to `inputs.read(&abs_path)` (reusing the resident `(dev, ino)`-verified `SourceHandle` with `O_NONBLOCK` + regular-file renewal on inode replacement), paired with `db.set_file_for_watch`, `single_fn_body_candidate` -> `session.hot_swap_function` (retaining `VerifyMode::Full` and both `inputs.snapshot() == inputs.files` checks), and `dev_host.apply_body_only_reload`.
- **After (release binary):**
  - `Q08_DEV_WATCH_OK` (`RC=0`), `lines=95001`, `init_ms=7134.062`, `reload_ms=[4.875, 3.785]`, `worst_reload_ms=4.875`, `max_reload_ms=50.0`, `within_budget=true`, `swapped=[1, 1]`, `results=["100", "105", "100"]`. (`145×` faster; `> 10×` under budget even at loadavg `87`.)

### 2. `#545` follow-ups (`test_watch.rs:458`, `c7_coff_repro.rs:19`)
- **Files:** `crates/slime-cli/src/test_watch.rs`, `crates/slime-cli/tests/c7_coff_repro.rs`
- Added `(!old.is_synthetic() && !f.all_spans_within(old)) || (old != next && !f.relocate_source_spans_in_place(old, next))` guard in `relocate_suffix` (`test_watch.rs:458`).
- Added `static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);` to the temp-dir name in `c7_coff_repro.rs:19` to eliminate parallel `AlreadyExists` races (`2/2 ok`).

### 3. `Y09` — dynamic `slime/debugConfig` and `slime/inspectKernel`
- **Files:** `crates/slime-db/src/codelens.rs`, `crates/slime-db/src/lib.rs`, `crates/slime-lsp/src/server.rs`, `crates/slime-lsp/tests/helium3_lsp_v3.rs`
- **Baseline (`1ced6694`):** `slime/debugConfig` returned a static template and `slime/inspectKernel` returned `-32601 Method not found`.
- **Fix:**
  - Added documented `KernelInfo`, `KernelParamInfo`, `KernelBindingInfo`, `KernelFieldInfo`, `KernelStructInfo`, `KernelSoaColumnInfo`, `KernelPointwiseInfo`, and `SlimeDb::inspect_kernels` backed by `slime_lower::lower_to_gpu`.
  - Replaced static `slime/debugConfig` with `resolve_debug_config` resolving `slime_pkg::Manifest::for_source`, `workspaceRoot`/`cwd`, `package`, `manifestPath`, `target`, `entry`/`entryKind`/`targetName`, `binaryPath`/`binaryExists` across `dist`/`target/debug`/`target/release`/`build`, optional `fn`, `gpuKernel`, `workgroups`, and launch `args`.
  - Routed `"slime/inspectKernel"` without altering `initialize` capability output (preserving command goldens).
- **Verified:** `helium3_lsp_v3` `2/2`, `lsp_e2e` `6/6`, `t06_proof` `9/9`, `slime-db --lib` `13/13`.

### 4. `K02` — wire `slime_mir::bounds` into `slime check --bounds` and `tools/freestanding/build.py`
- **Files:** `crates/slime-cli/src/commands/check/mod.rs`, `tools/freestanding/build.py`, goldens (`check/help.txt`, `help.txt`, `completions/output.txt`), `crates/slime-cli/tests/helium3_prov_v3.rs`
- **Baseline (`1ced6694`):** `slime check --bounds` exited `2` (`unknown option --bounds`).
- **Fix:** Added `--bounds`, `--bounds-chip` (`cortex-m4|mps2-an386|fe310|sifive_e`), `--bounds-entry`, `--max-stack`, `--max-alloc`, `--max-steps`, `--max-time-ns`, `--no-alloc`, and `--stack-usage` backed by `slime_mir::bounds::{analyze_function, analyze_module, verify_machine_stack_su}` (including `type BoundsCheckOutput` alias to satisfy strict `clippy::type_complexity`). Wired `tools/freestanding/build.py` to invoke `slime check --bounds --no-alloc --max-stack <remaining>` and optional `--stack-usage program.su`, recording `machine_stack_su_verified` and `machine_stack_inlined_omitted` honestly in `device.json`.
- **Verified:** `helium3_prov_v3::k02_check_bounds_passes_within_budget_and_fails_closed_over_budget_or_alloc` (pass within budget, `E_BOUND_LIMIT_EXCEEDED` on stack and steps, `E_BOUND_ALLOCATION` on `--no-alloc`, `.su` pass and `E_BOUND_DYNAMIC_STACK` fail-closed) + `tools/freestanding/tests/{test_boards,test_guards}.py` `10/10 ok` (`mps2-an386 672 B flash, stack <= 136/1024 B`; `sifive_e 964 B flash, stack <= 144/1024 B`).

### 5. `X03` — Windows NSIS installer manifest/verifier + offline signed-manifest self-update verification
- **Files:** `crates/slime-cli/src/package.rs`, `crates/slime-cli/src/commands/upgrade/mod.rs`, `tools/dist/desktop_installers.py`, `tools/dist/test_x03_desktop_installers.py`, goldens (`upgrade/help.txt`, `help.txt`, `completions/output.txt`), `crates/slime-cli/tests/helium3_prov_v3.rs`
- **Baseline (`1ced6694`):** `slime upgrade --manifest` exited `2` (`unknown option --manifest`); `build_nsis` did not emit a SHA-256 manifest; `desktop_installers.py` had no NSIS verifier/packaging branch.
- **Fix:**
  - `build_nsis` emits `.nsis-<slug>/manifest.json` (`schema_version=1`, `format="nsis"`, `executable_sha256`, `script_sha256` from `nsi_text.as_bytes()`, `installer_sha256: null` until built) and cites the manifest path on missing `makensis`.
  - `tools/dist/desktop_installers.py` adds `verify_nsis_script` (checks `Unicode True`, `MUI2.nsh`, `InstallDirRegKey HKCU`, `DisplayVersion`, 4-part numeric `VIProductVersion`, `PreviousVersion`, `WriteUninstaller`, `CreateShortcut`, `<slug>.exe`, `RequestExecutionLevel user`, case-insensitive `(?i)\brmdir\s+/r\b` rejection, host-path leak scan, and PE `MZ` header check if `*-setup.exe` exists), `is_nsis` branch in `cmd_package` (fail-closed if `makensis` missing), and `verify-origin nsis`.
  - `slime upgrade` adds offline Ed25519 + SHA-256 release-manifest verification matching `tools/redteam/sign_release.py` (`RELEASE_DOMAIN="slime-release-sig-v1"`): `--manifest`, `--manifest-sig`, `--manifest-pubkey`, `--artifact`, `--tag`, `--current-version`. Zero network calls; fail-closed on missing sig/pubkey, combining with advisory flags, bad domain/schema/tag, manifest SHA-256 mismatch, pubkey/signature mismatch, `--min-seq` rollback, semver downgrade, unsafe asset name, symlink artifact, artifact size mismatch, and artifact SHA-256 mismatch.
- **Verified:** `helium3_prov_v3` `x03_upgrade_manifest_*` & `x03_package_nsis_*` (`3/3 ok` with minimal valid PE32+ fixture), `ticket28_package` `4/4 ok`, `upgrade` `1/1 ok`, `test_x03_desktop_installers.py` `9/9 ok` (including `test_verify_nsis_script_passes_and_rejects_defects`).

### 6. `Q09` — zero-nerf SDK archive compaction & E2B Linux x86-64 measurement
- **File:** `tools/dist/stage-runtime.sh:57`
- **Fix:** Excluded `*/bench_*.c` alongside `*/test_*.c` in `copy_rt_dir` so `runtime/slime-rt-c/bench_l13_systems.c` (the only `bench_*.c` file in `runtime/`) is no longer shipped in SDK archives.
- **`lens-embed.tar.gz` double-compression constraint (left untouched, no nerfs):**
  - `bench/v03/w8/archive.mjs:10` pins `tools/dist/lens.mjs` and `tools/dist/package-lens.mjs` in `bench/v03/w8/public-pin.json`, and `tools/dist/tests/test_review_helium_dist.py:271-277` asserts both exact `public-pin.json` SHA-256 match and that `args.kind == "sdk" and size >= 10_000_000` stays intact in `tools/dist/pack_archive.py`.
  - `lens-embed.tar.gz` is `61,662 B` raw and `61,728 B` solo `xz -9e` (`+66 B` expansion, `0.47%` of the kit). Changing it requires an owner-approved `public-pin.json` update.
- **E2B Linux x86-64 measurement (`slime-linux-x64-v2`, `i6ch3x2x7m4e34r1tflxs`, auto-killed, `ACTIVE=0/6` confirmed):**
  - Snapshot: `1ced6694` + `stage-runtime.sh` `bench_*.c` exclusion (`cargo fetch --locked` run first only because `flate2` was absent from the older template cache; `package-kit.sh` itself stayed `--offline`).
  - `package-kit.sh` exited `1` at the unchanged `10,000,000 B` cap:
    - **Compact Linux x86-64 kit:** **`13,141,556 B`** (`sha256=f7b1bb2a21726d1d624e3c0030f71899a2d5e8efb75da06bc5e99380e04c5dff`; `+3,141,556 B` over cap; `+149,192 B` vs earlier `64783de0` measurement `12,992,364 B` due to compiler growth between `64783de0` and `1ced6694`).
    - **Symbols companion:** `25,088,337 B` (`sha256=2fbce23d4780a95079fb2e7a762c99f036586f722fb9f68ff162ff1ddda00f38`).
    - `OK: bench_l13_systems.c excluded`.
    - **Solo `xz -9e` (`FILTER_X86` on `bin/slime`) top contributors:**
      - `bin/slime`: **`10,207,988 B`** (`33,465,128 B` raw, stripped ELF64 PIE x86-64) — exceeds `10,000,000 B` **by itself** (`+207,988 B`) even with zero runtime/lib/font/lens files.
      - `share/slime/lib/libslime_net_h3_ffi.a`: `2,004,064 B` (`12,404,768 B` raw)
      - `share/slime/lib/libslime_net_ffi.a`: `340,708 B` (`2,606,042 B` raw)
      - `share/slime/runtime/slime-rt-desktop/fonts/DejaVuSans.ttf`: `302,688 B` (`759,720 B` raw)
      - `share/slime/lens/lens-embed.tar.gz`: `61,728 B` (`61,662 B` raw)
    - **Only duplicate `> 1 KiB`:** `share/slime/packages/stream_parser/std/json.slime` and `share/slime/std/json.slime` (`72,983 B` raw; intentionally adjacent for standalone `stream_parser` use and deduplicated inside XZ's window).

## Verification Commands & Results

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
cargo build --locked --offline --release -p slime-cli --bin slime
python3 bench/v010/q08/verify_dev_watch.py --slime "$SLIME" --scale-95k
cargo test --locked --offline --release -p slime-cli --test helium3_prov_v3 --test cli_command_goldens --test cli_registry_contract --test c7_coff_repro --test ticket28_package --test upgrade --no-fail-fast
cargo test --locked --offline --release -p slime-lsp --test helium3_lsp_v3 --test lsp_e2e --test t06_proof --no-fail-fast
cargo test --locked --offline --release -p slime-db --lib --no-fail-fast
cargo clippy --locked --offline -p slime-cli -p slime-lsp -p slime-db --all-targets -- -D warnings
python3 tools/spec_facts.py --check
SLIME="$SLIME" SLIME_BIN="$SLIME" python3 -B -m unittest discover -s tools/dist/tests -p 'test_*.py' -v
for f in tools/dist/test_pack_archive.py tools/dist/test_stage_compiler.py tools/dist/test_compare_toolchains.py tools/dist/test_p08_dist.py tools/dist/test_x03_desktop_installers.py; do python3 -B "$f"; done
mkdir -p target && SLIME_BIN="$SLIME" python3 -m unittest tools/freestanding/tests/test_boards.py tools/freestanding/tests/test_guards.py -v && rmdir target
git diff --check
```

| Check | Result |
| --- | --- |
| `verify_dev_watch.py --scale-95k` | **PASS** (`RC=0`, `reload_ms=[4.875, 3.785]`, budget `50.0 ms`) |
| `slime-cli` `helium3_prov_v3` | **3/3 ok** (rerun after PE32+ fixture fix) |
| `slime-cli` `cli_command_goldens` | **2/2 ok** |
| `slime-cli` `cli_registry_contract` | **3/3 ok** |
| `slime-cli` `c7_coff_repro` | **2/2 ok** |
| `slime-cli` `ticket28_package` | **4/4 ok** |
| `slime-cli` `upgrade` | **1/1 ok** |
| `slime-lsp` `helium3_lsp_v3` | **2/2 ok** (rerun after `gpu_buf<f32>` fixture fix) |
| `slime-lsp` `lsp_e2e` | **6/6 ok** |
| `slime-lsp` `t06_proof` | **9/9 ok** |
| `slime-db --lib` | **13/13 ok** |
| `clippy -p slime-cli -p slime-lsp -p slime-db --all-targets -- -D warnings` | **PASS** (0w/0e after `BoundsCheckOutput` alias) |
| `spec_facts.py --check` | **OK** (`compiler=0.0.10, keywords=36, stdlib=58, packages=300, cli=52, mcp=16, targets=29, diagnostics=275`) |
| `tools/dist/tests/` | **25 ran, 24 ok, 1 skipped** (Linux ELF `DT_NEEDED` upgrade probe) |
| `tools/dist/test_*.py` (5 scripts) | **28/28 ok** (`4+2+8+5+9`) |
| `tools/freestanding/tests/` | **10/10 ok** |
| `git diff --check` | **clean** |

## Still Open (Honest Disclosure)

- **`Q09` 10 MB compact Linux x86-64 SDK budget:** `13,141,556 B` vs `10,000,000 B` cap (`+3,141,556 B`). Because `bin/slime` alone compresses to `10,207,988 B` (`xz -9e` + `FILTER_X86`), meeting 10 MB requires shrinking the compiler binary itself or an owner decision on the cap / optional `libslime_net_h3_ffi.a`. `lens-embed.tar.gz` remains pinned in `bench/v03/w8/public-pin.json`.
- **Windows native execution:** `makensis` compilation of `.nsi` scripts into `*-setup.exe`, PE signing, and Windows `slime dev --watch` reload latency remain untested on Windows CI.
- **Linux `slime dev --watch` / ELF `DT_NEEDED` upgrade probe:** `test_rehearse_linux_deb_upgrade_uses_new_lib_dir` skipped on macOS host.
- **Atomic-save reload latency:** `inputs.read(&abs_path)` reuses the open `SourceHandle` for in-place saves (`4.875 ms` worst reload). An editor save that replaces the inode via rename triggers `SourceHandle::renew` (`open()`), which on loaded macOS hosts can incur OS file-open scanning latency.
- **Note on `BoundsCheckOutput` alias:** `crates/slime-cli/src/commands/check/mod.rs` received a type-alias refactor after `helium3_prov_v3` ran; `cargo clippy --all-targets -- -D warnings` verified clean compilation with zero warnings/errors.
