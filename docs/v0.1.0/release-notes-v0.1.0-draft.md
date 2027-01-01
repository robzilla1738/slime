# Slime v0.1.0 Release Notes (Rehearsal Draft — Not Authorized for Publication)

> **Status:** Local release rehearsal draft generated for work order `Q09` (workspace `Cargo.toml` version remains `0.0.10` pending owner sign-off in `Q10`). **Publication is NOT authorized.** Automatic tag-push triggers in `.github/workflows/release.yml` remain disabled (`workflow_dispatch` only, `rehearsal: true` by default). Per `Q07`, the pinned base catalog holds `2,015` unresolved obligations (`release decision: hold`, `publication_authorized: false`).

## Compatibility Commitments (`0.0.9` / `0.0.10` → `0.1.0`)

- **Edition and syntax:** Slime `0.5` is the default edition with compatibility checks and upgrade tooling (`slime upgrade-diff`) covering `0.2`/`0.3` diagnostics, `0.4` migration, and direct path dependency upgrades.
- **Version consistency:** `tools/dist/check-version.py` enforces identical workspace version strings across `Cargo.toml`, `Cargo.lock`, `runtime/slime-rt-c/slime_version.h`, `crates/slime-wasm`, `crates/slime-net/ffi`, `apps/order_service/slime_server/Cargo.lock`, `tools/dist/install.{sh,ps1}`, `tools/dist/homebrew/slime.rb`, and `tools/dist/winget/SlimeLang.Slime.yaml`.
- **Immutable lockfiles:** `slime check --offline --locked` enforces content-addressed SHA-256 package hashes and rejects local modification (`E0221`) or missing vendored inputs (`E0202`).
- **Additive features and declared graphs:** Build graphs (`tools/dist/build_graph.py`) permit additive features only and reject host/path/clock leakage.
- **Release safety:** `slime build --target web --release` excludes ELF-only `--icf=safe` flags from `wasm-ld` (PR `#584`); Linux ELF LLD release builds retain `--icf=safe`.
- **Ecosystem packages:** `bench/v008/packages/ecosystem_audit.py --strict-trusted` passes `66/66` packages under `packages/` (`66/66` with `license`, `slime` compat range, and `README.md`; `65/65` library consumer probes; `63/63` tested packages / `121` tests executed; `0` unverified `trusted` packages).

## Offline Installation, Verification, Upgrade, and Rollback

1. **Verify checksums before extracting** (replace `<archive>` with your host tarball):

```sh
sha256sum -c SHA256SUMS
# or on macOS:
shasum -a 256 -c SHA256SUMS
```

2. **Verify the signed release manifest** (once signed with the project owner's production Ed25519 public key; rehearsal uses an ephemeral key deleted immediately after verification):

```sh
python3 -B tools/redteam/sign_release.py verify \
  --tag <TAG> \
  --manifest release-manifest.json \
  --sig release-manifest.sig.json \
  --pubkey <PINNED_ED25519_PUBKEY_HEX>
```

3. **Extract and run offline with no network access:**

```sh
tar -xzf slime-<version>-<platform>.tar.gz
export SLIME_BIN="$PWD/slime-<version>-<platform>/bin/slime"
"$SLIME_BIN" --version
"$SLIME_BIN" test examples/01_hello_math.slime --offline --no-record
"$SLIME_BIN" build examples/05_web_physics_lib.slime --lib --release --target web --offline --out out-web
```

4. **Staged dependency upgrade and rollback (`slime upgrade-diff`):**

```sh
# Preview and apply a direct path dependency upgrade (records an undo digest):
"$SLIME_BIN" upgrade-diff OLD_PKG NEW_PKG --consumer APP_DIR --plan --json
"$SLIME_BIN" upgrade-diff OLD_PKG NEW_PKG --consumer APP_DIR --apply --json

# Verify under immutable lockfile:
"$SLIME_BIN" check APP_DIR --offline --locked
"$SLIME_BIN" test APP_DIR --offline --no-record

# Roll back atomically using the digest printed by --apply:
"$SLIME_BIN" upgrade-diff APP_DIR --restore <UNDO_DIGEST> --json
"$SLIME_BIN" check APP_DIR --offline --locked
```

## Task and Concurrency Changes (`S04`, `S07`, `W01`)

- **Waiter scalability and stack guard reporting (`S04`):** Replaced O(N²) `VecDeque` scans in `crates/slime-tasks/src/sync.rs` and `runtime/slime-rt-tasks` with open-addressed `st_id_map_t` backward-shift maps, slab-backed waiter arenas, and shared binary min-heap deadline queues. Added configurable fiber stack size (`slime_task_pool_set_stack_size`, default `256 KiB`), fiber cache cap, `mincore()` residency reporting, and async-signal-safe guard-page overflow diagnostics (`exit 134`).
  - Linux x86-64 parked task measurements (`S04`): `100,000` parked tasks = `21.60 MiB` (`226.5 B/task`, `31.06 ms` park, `22.18 ms` drain, `36.16 MiB` max RSS); `500,000` parked tasks = `107.00 MiB` (`224.4 B/task`, `210.19 ms` park, `214.46 ms` drain, `167.16 MiB` max RSS).
  - Pre-`Q09` stabilization (PR `#582`) resolved a `chan_v007` blocking-waiter wakeup race in `chan_next_recv_wake_locked` (verified across `SLIME_TASK_WORKERS=1,2,4,8` and ASan/UBSan).
- **Parallel composition (`S07`):** Default contiguous 4-partition `par_map` reached `3.68x` speedup (`21.04 ms`) on a 4-vCPU Linux x86-64 host while preserving deterministic results across VM, JIT, LLVM `-O0` ASan/UBSan, `-O3`, and freestanding `wasm32`.
- **Multicore replay (`W01`):** Added `SLMMCR01` cache-line-aligned 64-byte `CompactSyncRecord` ring recording in `crates/slime-replay/src/multicore/` (verified on Linux x86-64 8 vCPU; 64-core physical machine run remains open).

## Recording Cost (`T02`, `V04`) and Binary Size (`B05`)

- **Dead-recorder erasure (`T02`):** Programs with zero recordable effects link zero recorder symbols and keep identical byte size even when `--record` / `--record-runtime` is supplied. Effectful programs omit recorder symbols by default unless opted in.
- **Flight recorder (`T02`):** POSIX `MAP_SHARED` `SLMRNG01` ring with alternating A/B headers, `SLMCMP01` LZ77 batched compression, async-signal-safe crash dump, and redact-before-truncate secret scrubbing (`0` leaks in `Shop` `SIGKILL` ring scan). Shared-VM timing spread measured `off_med = 261.67 ms`, `on_med = 268.81 ms` (`med_ratio = 0.9832`, worst `0.9126`).
- **WebSocket frame recording (`Y05`, Wave 2G / PR `#576`):** `ws_scan_frames_locked` records RFC 6455 frame metadata after HTTP `101` upgrade and fails closed via `http_gap_locked` on invalid RSV bits, fragmented or oversized control frames, MSB-set 64-bit lengths, or truncated headers.
- **Profile-guided optimization (`V04`):** `PgoMode::Off` links zero recorder/PGO bytes and adds zero fast-math flags. On the `shop` Day-2 service benchmark (`128` requests), PGO binary grew `172,840 B -> 189,256 B` (`+9.5%`), elapsed `41.996 ms -> 43.562 ms` (`-3.73%`), CPU `88.59 us/req -> 87.28 us/req` (`+1.47%`).
- **Size attribution and Linux growth (`B05`, `S04`):** `slime size --attribution` / `--diff-causes` partitions ELF64, Mach-O, Wasm Component Model, and HTML bundles into 11 exhaustive non-overlapping byte classes (`0` unassigned bytes on `asteroids_html.json`). A38 `hello` caps hold (`<= 14,504 B` native Linux, `<= 181 B` web Wasm). `S04` waiter-arena refactors held `order_service.binary_bytes` at `+1.925%` (`<= 2.0%`) after trimming `7,312 B` from `slime_tasks.o` and `1,595 B` from `slime_net_v1.o`.
- **Self-hosting (`Z04`) and migration (`Z05`):** Three-stage self-hosting fixed point (`stage2 == stage3 == stage4`), diverse Rust seed DDC, and diverse host C compiler DDC (`clang 23.1.8` vs `Apple clang 21.0.0`) passed on macOS ARM64 (`primary_s2.c`: `905,562 B`); `Z05` completed a reversible strangler-fig migration of `bench/v007/rust_order` into Slime with zero compiler/runtime edits.

## Qualification by Target (`P08`, `Q04`)

`P08` registers `29` target descriptors (`tier1=6`, `tier2=7`, `tier3=14`, `planned=2`; `W32=12`, `W64=17`). Latest `Q04` host qualification (`macOS 27.3.1`, Apple M5 Max, `rustc 1.100.1`, LLVM/Clang `23.1.8`, OpenSSL `4.1.1`) reported `29` receipts:
- **Passed on physical hardware (`2`):** host `macos-arm64` native and `wasm32` web/browser (`Chrome`, `Firefox` Nightly, `orbit`/`fluid`).
- **Cross-compiled only (`21`):** targets lacking local physical execution hardware (including Linux x86-64/arm64, Windows x86-64/arm64, RISC-V, iOS/embedded; note `K03` x86_64 Multiboot1 and `aarch64` kernels also boot/link in QEMU).
- **Blocked by missing SDK/toolchain (`6`):** targets requiring Android SDK or external proprietary/Xtensa toolchains absent on the qualification host.

## Known Limits and Open Items Before Final Release (`Q10`)

- **No publication authorized:** `Q07` holds `2,015` unresolved base obligations; `Cargo.toml` remains at `0.0.10`.
- **Production signing key:** Rehearsal signs and verifies using an ephemeral local Ed25519 key deleted on exit. Production releases require the project owner's offline `SLIME_RELEASE_SIGNING_KEY` and pinned public key.
- **Cross-OS second-machine reproducibility:** Byte-for-byte cross-directory Wasm reproducibility is verified locally on macOS ARM64; fresh post-Wave-3 GitHub Actions / E2B Linux x86-64, macOS Intel, and Windows x86-64 MSVC runs and physical cross-OS second-machine rebuilds remain open.
- **Physical hardware gaps:** Physical 64-core server (`W01`), Windows D3D12 / Linux Vulkan compute (`G06`), Linux/Windows audio & desktop hosts, Android SDK device runs, and Safari Remote Automation (`Q04`) remain open.
- **Exact CI follow-up:** `packages/stream_parser/slime.lock` should be re-checked with `slime check --offline --locked` whenever `std/` changes (PR `#575` refreshed all 9 stale lockfiles prior to Wave 2G's `std/` edits).
